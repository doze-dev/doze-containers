//! The structures of files, as bytes: an inode, the root of its extent tree and the block of one, a directory block,
//! and the journal's superblock.

use crate::crc;
use crate::layout::{BLOCK_EXTENTS, INODE_EXTENTS, Mapping};
use crate::ondisk::{BLOCK, EXTRA_ISIZE, INODE_SIZE, hi, inode_seed, lo, put, put16, put32};

/// A directory block's last 12 bytes hold its checksum, dressed as an entry no reader lists.
const DIR_TAIL: usize = 12;

pub(crate) const S_IFDIR: u16 = 0o040_000;
pub(crate) const S_IFREG: u16 = 0o100_000;
const EXTENTS_FL: u32 = 0x8_0000;

#[derive(Debug, Clone)]
pub(crate) struct Inode {
    /// Type and permissions.
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub links: u16,
    /// Blocks of the file system it holds, its extent tree's included.
    pub blocks: u64,
    pub map: [u8; 60],
    pub time: u64,
}

/// A file or directory inode (2, the journal's 8, and 11), with every field this profile uses and its checksum.
pub(crate) fn inode(i: &Inode, ino: u32, fs_seed: u32) -> [u8; INODE_SIZE] {
    let mut b = [0u8; INODE_SIZE];
    put16(&mut b, 0x00, i.mode);
    put16(&mut b, 0x02, i.uid as u16);
    put32(&mut b, 0x04, lo(i.size));
    for at in [0x08, 0x0C, 0x10, 0x90] {
        put32(&mut b, at, lo(i.time)); // access, change, modification, creation
    }
    put16(&mut b, 0x18, i.gid as u16);
    put16(&mut b, 0x1A, i.links);
    let sectors = i.blocks * 8;
    put32(&mut b, 0x1C, lo(sectors));
    put32(&mut b, 0x20, EXTENTS_FL);
    put(&mut b, 0x28, &i.map);
    put32(&mut b, 0x6C, hi(i.size));
    put16(&mut b, 0x74, hi(sectors) as u16);
    put16(&mut b, 0x78, (i.uid >> 16) as u16);
    put16(&mut b, 0x7A, (i.gid >> 16) as u16);
    put16(&mut b, 0x80, EXTRA_ISIZE);
    // The 32-bit time is signed, and the low two bits of the "extra" word count the 2^32 seconds to add to it: a
    // time from 2038 on has a negative low half and one more there (the kernel's `ext4_encode_extra_time`).
    let epoch = hi(i.time.wrapping_sub(i64::from(lo(i.time) as i32) as u64)) & 3;
    for at in [0x84, 0x88, 0x8C, 0x94] {
        put32(&mut b, at, epoch);
    }
    inode_csum(&mut b, ino, fs_seed, true);
    b
}

/// A reserved inode nothing uses (3 to 7, 9 and 10), or with `time` the bad-blocks inode (1): `mke2fs` writes them
/// in the old 128-byte form, so their checksum has only its low half.
pub(crate) fn reserved_inode(ino: u32, time: Option<u64>, fs_seed: u32) -> [u8; INODE_SIZE] {
    let mut b = [0u8; INODE_SIZE];
    if let Some(time) = time {
        for at in [0x08, 0x0C, 0x10] {
            put32(&mut b, at, lo(time));
        }
    }
    inode_csum(&mut b, ino, fs_seed, false);
    b
}

fn inode_csum(b: &mut [u8; INODE_SIZE], ino: u32, fs_seed: u32, extra: bool) {
    let csum = crc::raw(inode_seed(fs_seed, ino), b);
    put16(b, 0x7C, csum as u16);
    if extra {
        put16(b, 0x82, (csum >> 16) as u16);
    }
}

/// The head of an extent tree node: magic, entries, room, depth, and a generation nothing uses.
fn extent_header(b: &mut [u8], entries: usize, max: usize, depth: u16) {
    put16(b, 0, 0xF30A);
    put16(b, 2, entries as u16);
    put16(b, 4, max as u16);
    put16(b, 6, depth);
}

fn extents(b: &mut [u8], map: &Mapping, limit: usize) {
    for (n, e) in map.extents.iter().take(limit).enumerate() {
        let at = 12 + n * 12;
        put32(b, at, e.logical);
        put16(b, at + 4, e.len as u16);
        put16(b, at + 6, hi(e.start) as u16);
        put32(b, at + 8, lo(e.start));
    }
}

/// The 60 bytes of an inode that map its blocks: up to four extents, or one pointer to the block that holds them.
///
/// In the second case the bytes after the pointer are the second, third and fourth extents: `mke2fs` grows the tree
/// by moving the inode's four extents to a block and writing the pointer over the first, and e2fsck ignores what is
/// past the entries the header counts. They are kept so that the image is the one `mke2fs` makes.
pub(crate) fn extent_root(map: &Mapping) -> [u8; 60] {
    let mut b = [0u8; 60];
    extents(&mut b, map, INODE_EXTENTS);
    match map.leaf {
        None => extent_header(&mut b, map.extents.len(), INODE_EXTENTS, 0),
        Some(leaf) => {
            extent_header(&mut b, 1, INODE_EXTENTS, 1);
            put32(&mut b, 12, 0); // from the file's first block on
            put32(&mut b, 16, lo(leaf));
            put32(&mut b, 20, hi(leaf) & 0xFFFF); // high 16 bits, then two unused bytes
        }
    }
    b
}

/// The block of an extent tree that holds a file's extents, with its checksum after the last slot.
pub(crate) fn extent_leaf(map: &Mapping, ino: u32, fs_seed: u32) -> Vec<u8> {
    let mut b = vec![0u8; BLOCK];
    extent_header(&mut b, map.extents.len(), BLOCK_EXTENTS, 0);
    extents(&mut b, map, BLOCK_EXTENTS);
    let tail = 12 + BLOCK_EXTENTS * 12;
    let csum = crc::raw(inode_seed(fs_seed, ino), b.get(..tail).unwrap_or_default());
    put32(&mut b, tail, csum);
    b
}

/// One entry of a directory: the inode, the name, and the file type (2 is a directory).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Entry<'a> {
    pub ino: u32,
    pub name: &'a [u8],
    pub kind: u8,
}

/// A directory block of the directory `dir`: the entries, the last one stretched to the end (an empty block is one
/// entry with no inode), then the checksum tail.
pub(crate) fn dir_block(entries: &[Entry<'_>], dir: u32, fs_seed: u32) -> Vec<u8> {
    let mut b = vec![0u8; BLOCK];
    let end = BLOCK - DIR_TAIL;
    let mut at = 0;
    for (n, e) in entries.iter().enumerate() {
        let need = (8 + e.name.len()).next_multiple_of(4);
        let len = if n + 1 == entries.len() {
            end - at
        } else {
            need
        };
        put32(&mut b, at, e.ino);
        put16(&mut b, at + 4, len as u16);
        put(&mut b, at + 6, &[e.name.len() as u8, e.kind]);
        put(&mut b, at + 8, e.name);
        at += len;
    }
    if entries.is_empty() {
        put16(&mut b, 4, end as u16);
    }
    put16(&mut b, end + 4, DIR_TAIL as u16);
    put(&mut b, end + 6, &[0, 0xDE]);
    let csum = crc::raw(inode_seed(fs_seed, dir), b.get(..end).unwrap_or_default());
    put32(&mut b, end + 8, csum);
    b
}

/// The journal's superblock (version 2), for an empty journal of `blocks` blocks that belongs to the file system
/// `uuid`. The journal's own numbers are big-endian.
///
/// No feature flag is set, as `mke2fs` leaves it: the kernel turns on the journal's 64-bit block numbers and its
/// version-3 checksums at the first mount of a `64bit`, `metadata_csum` file system and writes this block again.
pub(crate) fn journal_super(blocks: u32, uuid: &[u8; 16]) -> Vec<u8> {
    let mut b = vec![0u8; BLOCK];
    let words: [(usize, u32); 7] = [
        (0, 0xC03B_3998),
        (4, 4), // a version 2 superblock
        (12, BLOCK as u32),
        (16, blocks),
        (20, 1), // the first block of the log
        (24, 1), // the first transaction expected
        (64, 1), // one file system uses this journal
    ];
    for (at, v) in words {
        put(&mut b, at, &v.to_be_bytes());
    }
    put(&mut b, 48, uuid);
    b
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Extent;
    use crate::ondisk::fs_seed;

    const UUID: [u8; 16] = [
        0x0f, 0x1e, 0x2d, 0x3c, 0x4b, 0x5a, 0x49, 0x78, 0x86, 0x95, 0xa4, 0xb3, 0xc2, 0xd1, 0xe0,
        0xff,
    ];
    const TIME: u64 = 1_700_000_000;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn map(extents: &[(u32, u64, u32)], leaf: Option<u64>) -> Mapping {
        let extents = extents
            .iter()
            .map(|&(logical, start, len)| Extent {
                logical,
                start,
                len,
            })
            .collect();
        Mapping { extents, leaf }
    }

    fn csum(inode: &[u8; INODE_SIZE]) -> u32 {
        let half = |at: usize| u32::from(u16::from_le_bytes([inode[at], inode[at + 1]]));
        half(0x7C) | half(0x82) << 16
    }

    /// The inodes of the 64 MiB image `mke2fs` made (tests/fixtures), by the checksums `debugfs stat` prints and
    /// the bytes a hex dump shows.
    #[test]
    fn inodes_are_mke2fs_s() {
        let seed = fs_seed(&UUID);
        let root = Inode {
            mode: S_IFDIR | 0o755,
            uid: 0,
            gid: 0,
            size: 4096,
            links: 3,
            blocks: 1,
            map: extent_root(&map(&[(0, 3, 1)], None)),
            time: TIME,
        };
        let bytes = inode(&root, 2, seed);
        assert_eq!(csum(&bytes), 0x1ade_495a);
        assert_eq!(
            hex(&bytes[..0x28]),
            "ed4100000010000000f1536500f1536500f153650000000000000300080000000000080000000000"
        );
        assert_eq!(
            hex(&bytes[0x28..0x40]),
            "0af301000400000000000000000000000100000003000000"
        );
        assert_eq!(
            hex(&bytes[0x80..0x98]),
            "2000de1a00000000000000000000000000f1536500000000"
        );
        let lost_found = Inode {
            mode: S_IFDIR | 0o700,
            size: 16384,
            links: 2,
            blocks: 4,
            map: extent_root(&map(&[(0, 4, 4)], None)),
            ..root.clone()
        };
        assert_eq!(csum(&inode(&lost_found, 11, seed)), 0x7ba9_bacb);
        let journal = Inode {
            mode: S_IFREG | 0o600,
            size: 1024 * 4096,
            links: 1,
            blocks: 1024,
            map: extent_root(&map(&[(0, 8, 10), (10, 19, 15), (25, 546, 999)], None)),
            ..root
        };
        assert_eq!(csum(&inode(&journal, 8, seed)), 0xb725_e726);
    }

    #[test]
    fn reserved_inodes_are_mke2fs_s() {
        let seed = fs_seed(&UUID);
        let low = |b: [u8; INODE_SIZE]| u16::from_le_bytes([b[0x7C], b[0x7D]]);
        assert_eq!(low(reserved_inode(1, Some(TIME), seed)), 0x7fd0);
        assert_eq!(low(reserved_inode(3, None, seed)), 0x5423);
        assert_eq!(low(reserved_inode(7, None, seed)), 0xbd1b);
        let seven = reserved_inode(7, None, seed);
        assert!(
            seven
                .iter()
                .enumerate()
                .all(|(at, b)| *b == 0 || at == 0x7C || at == 0x7D)
        );
    }

    #[test]
    fn wide_owners_sizes_and_late_times() {
        let i = Inode {
            mode: S_IFREG,
            uid: 0x0001_86A0,
            gid: 0x0002_0003,
            size: 5 << 32,
            links: 1,
            blocks: 1 << 30,
            map: [0; 60],
            time: (1 << 32) + (1 << 31) + 5,
        };
        let b = inode(&i, 12, 0);
        assert_eq!(
            (hex(&b[0x02..0x04]), hex(&b[0x78..0x7A])),
            ("a086".into(), "0100".into())
        );
        assert_eq!(
            (hex(&b[0x18..0x1A]), hex(&b[0x7A..0x7C])),
            ("0300".into(), "0200".into())
        );
        assert_eq!(
            (hex(&b[0x04..0x08]), hex(&b[0x6C..0x70])),
            ("00000000".into(), "05000000".into())
        );
        assert_eq!(
            (hex(&b[0x1C..0x20]), hex(&b[0x74..0x76])),
            ("00000000".into(), "0200".into())
        );
        // 2^32 + 2^31 + 5: the low half is negative as a signed number, so two epochs are added, not one.
        assert_eq!(
            (hex(&b[0x08..0x0C]), hex(&b[0x8C..0x90])),
            ("05000080".into(), "02000000".into())
        );
        let before_2038 = Inode {
            time: i32::MAX as u64,
            ..i.clone()
        };
        assert_eq!(hex(&inode(&before_2038, 12, 0)[0x84..0x88]), "00000000");
        let after = Inode { time: 1 << 31, ..i };
        assert_eq!(hex(&inode(&after, 12, 0)[0x84..0x88]), "01000000");
    }

    /// The directory blocks of that image.
    #[test]
    fn directory_blocks_are_mke2fs_s() {
        let seed = fs_seed(&UUID);
        let entry = |ino, name| Entry { ino, name, kind: 2 };
        let root = dir_block(
            &[
                entry(2, &b"."[..]),
                entry(2, b".."),
                entry(11, b"lost+found"),
            ],
            2,
            seed,
        );
        assert_eq!(
            hex(&root[..0x24]),
            "020000000c0001022e000000020000000c0002022e2e00000b000000dc0f0a026c6f7374"
        );
        assert_eq!(hex(&root[0xFF4..]), "000000000c0000ded9e749f3");
        let first = dir_block(&[entry(11, &b"."[..]), entry(2, b"..")], 11, seed);
        assert_eq!(
            hex(&first[..0x18]),
            "0b0000000c0001022e00000002000000e80f02022e2e0000"
        );
        assert_eq!(hex(&first[0xFF4..]), "000000000c0000de7dd8bc17");
        let empty = dir_block(&[], 11, seed);
        assert_eq!(hex(&empty[..8]), "00000000f40f0000");
        assert_eq!(hex(&empty[0xFF4..]), "000000000c0000de93fecc45");
    }

    /// The journal's superblock in that image, and the extent block of the gibibyte journal of a terabyte image.
    #[test]
    fn the_journal_s_blocks_are_mke2fs_s() {
        let js = journal_super(1024, &UUID);
        assert_eq!(
            hex(&js[..0x20]),
            "c03b399800000004000000000000100000000400000000010000000100000000"
        );
        assert_eq!(
            hex(&js[0x30..0x44]),
            "0f1e2d3c4b5a49788695a4b3c2d1e0ff00000001"
        );
        assert!(js[0x44..].iter().all(|b| *b == 0));

        let runs: Vec<(u32, u64, u32)> = (0..8)
            .map(|n| (n * 32768, 134_250_496 + u64::from(n) * 32768, 32768))
            .collect();
        let journal = map(&runs, Some(134_250_495));
        let leaf = extent_leaf(&journal, 8, fs_seed(&UUID));
        assert_eq!(
            hex(&leaf[..0x24]),
            "0af308005401000000000000000000000080000000800008008000000080000000000108"
        );
        assert_eq!(hex(&leaf[0xFFC..]), "dc144456");
        // The inode points to the block, and keeps the three extents the pointer did not overwrite.
        let root = extent_root(&journal);
        assert_eq!(
            hex(&root[..24]),
            "0af30100040001000000000000000000ff7f000800000000"
        );
        assert_eq!(hex(&root[24..36]), "008000000080000000000108");
    }
}
