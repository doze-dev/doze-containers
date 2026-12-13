//! The reader's files: the inodes of group 0, the extent trees, the root directory, `lost+found` and the journal
//! ([`super::reader`] reads the layout around them). Adds the blocks they hold to the list of blocks in use.

use doze_ext4::Options;

use super::reader::Group;
use super::superblock::Super;
use super::{BLOCK, SparseDisk, be32, crc32c, le16, le32};

const INODE: usize = 256;
const S_IFDIR: u16 = 0o040_000;
const S_IFREG: u16 = 0o100_000;
const EXTENTS_FL: u32 = 0x8_0000;

pub struct Journal {
    pub blocks: u64,
    pub extents: usize,
    pub leaf: bool,
}

struct Ino {
    raw: Vec<u8>,
    seed: u32,
}

impl Ino {
    fn mode(&self) -> u16 {
        le16(&self.raw, 0x00)
    }

    fn size(&self) -> u64 {
        u64::from(le32(&self.raw, 0x04)) | u64::from(le32(&self.raw, 0x6C)) << 32
    }

    fn owner(&self) -> (u32, u32) {
        let id = |low: usize, high: usize| {
            u32::from(le16(&self.raw, low)) | u32::from(le16(&self.raw, high)) << 16
        };
        (id(0x02, 0x78), id(0x18, 0x7A))
    }

    /// Blocks held, from the count of 512-byte sectors.
    fn blocks(&self) -> u64 {
        let sectors = u64::from(le32(&self.raw, 0x1C)) | u64::from(le16(&self.raw, 0x74)) << 32;
        assert_eq!(sectors % 8, 0);
        sectors / 8
    }
}

/// Reads inode `ino` of group 0 and checks its checksum: both halves when the inode has the extra fields, the low
/// half alone when it is in the old 128-byte form.
fn inode(table: &[u8], ino: u32, sb: &Super) -> Ino {
    let at = (ino as usize - 1) * INODE;
    let raw = table[at..at + INODE].to_vec();
    let seed = crc32c(
        crc32c(sb.csum_seed, &ino.to_le_bytes()),
        &0u32.to_le_bytes(),
    );
    let extra = le16(&raw, 0x80);
    let mut zeroed = raw.clone();
    zeroed[0x7C..0x7E].fill(0);
    if extra >= 4 {
        zeroed[0x82..0x84].fill(0);
    }
    let csum = crc32c(seed, &zeroed);
    assert_eq!(le16(&raw, 0x7C), csum as u16, "checksum of inode {ino}");
    if extra >= 4 {
        assert_eq!(
            le16(&raw, 0x82),
            (csum >> 16) as u16,
            "high checksum of inode {ino}"
        );
    }
    assert_eq!(le32(&raw, 0x64), 0, "generation of inode {ino}");
    Ino { raw, seed }
}

/// An inode in use: its times are the creation time, it has the extra fields, it is mapped by extents, and it has
/// no extended attributes, no deletion time and no flags but that.
fn check_live(ino: &Ino, o: &Options, n: u32) {
    let b = &ino.raw;
    assert_eq!(le16(b, 0x80), 32, "extra size of inode {n}");
    for (at, extra) in [(0x08, 0x8C), (0x0C, 0x84), (0x10, 0x88), (0x90, 0x94)] {
        // As the kernel decodes it: a signed 32-bit time, plus 2^32 seconds for each count in the extra's low bits.
        let decoded = i64::from(le32(b, at) as i32) + (i64::from(le32(b, extra) & 3) << 32);
        assert_eq!(decoded, o.created as i64, "a time of inode {n}");
        assert_eq!(le32(b, extra) >> 2, 0, "no nanoseconds in inode {n}");
    }
    assert_eq!(
        (le32(b, 0x14), le32(b, 0x20), le32(b, 0x68)),
        (0, EXTENTS_FL, 0),
        "inode {n}"
    );
    assert!(
        b[0x98..].iter().all(|x| *x == 0),
        "nothing after the creation time in inode {n}"
    );
}

fn extent(node: &[u8], n: usize) -> (u64, u64, u64) {
    let at = 12 + n * 12;
    let start = u64::from(le32(node, at + 8)) | u64::from(le16(node, at + 6)) << 32;
    (
        u64::from(le32(node, at)),
        start,
        u64::from(le16(node, at + 4)),
    )
}

/// The extents of an inode, as (first block of the file, first block on disk, length), and the tree's own block if
/// it has one. Checks that they map the file from its first block to its last with no gap.
fn extents(
    ino: &Ino,
    n: u32,
    sb: &Super,
    disk: &SparseDisk,
) -> (Vec<(u64, u64, u64)>, Option<u64>) {
    let root = &ino.raw[0x28..0x64];
    assert_eq!(
        (le16(root, 0), le16(root, 4), le32(root, 8)),
        (0xF30A, 4, 0),
        "extent header of inode {n}"
    );
    let entries = usize::from(le16(root, 2));
    let (list, leaf): (Vec<_>, _) = match le16(root, 6) {
        0 => {
            assert!((1..=4).contains(&entries));
            ((0..entries).map(|e| extent(root, e)).collect(), None)
        }
        1 => {
            assert_eq!(
                (entries, le32(root, 12), le16(root, 22)),
                (1, 0, 0),
                "one index entry, from block 0"
            );
            let at = u64::from(le32(root, 16)) | u64::from(le16(root, 20)) << 32;
            assert!(at < sb.blocks);
            let node = disk.block(at);
            assert_eq!(
                (le16(&node, 0), le16(&node, 4), le16(&node, 6)),
                (0xF30A, 340, 0),
                "leaf of inode {n}"
            );
            let count = usize::from(le16(&node, 2));
            assert!(
                (5..=340).contains(&count),
                "a leaf only when the inode cannot hold the extents"
            );
            assert_eq!(
                le32(&node, 4092),
                crc32c(ino.seed, &node[..4092]),
                "extent block checksum"
            );
            assert!(node[12 + count * 12..4092].iter().all(|b| *b == 0));
            ((0..count).map(|e| extent(&node, e)).collect(), Some(at))
        }
        depth => panic!("extent tree of inode {n} has depth {depth}"),
    };
    let mut next = 0;
    for (logical, start, len) in &list {
        assert_eq!(*logical, next, "inode {n}: a gap or an overlap in the file");
        assert!((1..=32768).contains(len), "an extent of {len} blocks");
        assert!(
            start + len <= sb.blocks,
            "inode {n}: an extent past the end"
        );
        next += len;
    }
    assert_eq!(
        next * BLOCK as u64,
        ino.size(),
        "inode {n}: the extents cover the size"
    );
    assert_eq!(
        ino.blocks(),
        next + u64::from(leaf.is_some()),
        "inode {n}: the block count"
    );
    (list, leaf)
}

/// The entries of a directory block: (inode, type, name). Checks the chain of record lengths and the tail.
fn entries(block: &[u8], seed: u32) -> Vec<(u32, u8, Vec<u8>)> {
    let end = BLOCK - 12;
    assert_eq!(
        (
            le32(block, end),
            le16(block, end + 4),
            block[end + 6],
            block[end + 7]
        ),
        (0, 12, 0, 0xDE),
        "tail"
    );
    assert_eq!(
        le32(block, end + 8),
        crc32c(seed, &block[..end]),
        "directory block checksum"
    );
    let mut out = Vec::new();
    let mut at = 0;
    while at < end {
        let (ino, len, name_len) = (
            le32(block, at),
            usize::from(le16(block, at + 4)),
            usize::from(block[at + 6]),
        );
        assert!(
            len % 4 == 0 && len >= (8 + name_len).next_multiple_of(4),
            "record length {len} at {at}"
        );
        let name = block[at + 8..at + 8 + name_len].to_vec();
        assert!(
            block[at + 8 + name_len..at + len].iter().all(|b| *b == 0),
            "padding after a name"
        );
        if ino != 0 {
            out.push((ino, block[at + 7], name));
        } else {
            assert_eq!((name_len, block[at + 7]), (0, 0), "an empty entry");
        }
        at += len;
    }
    assert_eq!(at, end, "the entries end where the tail begins");
    out
}

fn claim(list: &[(u64, u64, u64)], leaf: Option<u64>, used: &mut Vec<(u64, u64)>) -> Vec<u64> {
    used.extend(list.iter().map(|(_, start, len)| (*start, start + len)));
    used.extend(leaf.map(|at| (at, at + 1)));
    list.iter()
        .flat_map(|(_, start, len)| *start..start + len)
        .collect()
}

fn check_dirs(
    table: &[u8],
    sb: &Super,
    o: &Options,
    disk: &SparseDisk,
    used: &mut Vec<(u64, u64)>,
) {
    let entry = |ino: u32, name: &[u8]| (ino, 2u8, name.to_vec());
    let root = inode(table, 2, sb);
    check_live(&root, o, 2);
    assert_eq!(root.mode(), S_IFDIR | o.root_mode);
    assert_eq!(root.owner(), (o.root_uid, o.root_gid));
    assert_eq!(
        (le16(&root.raw, 0x1A), root.size()),
        (3, 4096),
        "root: \".\", \"..\" and lost+found's \"..\""
    );
    let (list, leaf) = extents(&root, 2, sb, disk);
    let blocks = claim(&list, leaf, used);
    let want = vec![entry(2, b"."), entry(2, b".."), entry(11, b"lost+found")];
    assert_eq!(entries(&disk.block(blocks[0]), root.seed), want);

    let lf = inode(table, 11, sb);
    check_live(&lf, o, 11);
    assert_eq!((lf.mode(), lf.owner()), (S_IFDIR | 0o700, (0, 0)));
    assert_eq!(
        (le16(&lf.raw, 0x1A), lf.size()),
        (2, 16384),
        "lost+found: its name and its \".\""
    );
    let (list, leaf) = extents(&lf, 11, sb, disk);
    let blocks = claim(&list, leaf, used);
    assert_eq!(
        entries(&disk.block(blocks[0]), lf.seed),
        vec![entry(11, b"."), entry(2, b"..")]
    );
    for block in &blocks[1..] {
        assert_eq!(
            entries(&disk.block(*block), lf.seed),
            vec![],
            "the rest of lost+found is empty"
        );
    }
}

/// The journal: a regular file of whole extents whose first block is a version-2 superblock for an empty log, and
/// whose other blocks were never written.
fn check_journal(
    table: &[u8],
    sb: &Super,
    o: &Options,
    disk: &SparseDisk,
    used: &mut Vec<(u64, u64)>,
) -> Journal {
    let ino = inode(table, 8, sb);
    check_live(&ino, o, 8);
    assert_eq!(
        (ino.mode(), ino.owner(), le16(&ino.raw, 0x1A)),
        (S_IFREG | 0o600, (0, 0), 1)
    );
    let (list, leaf) = extents(&ino, 8, sb, disk);
    let blocks = ino.size() / BLOCK as u64;
    assert!(
        blocks >= 1024,
        "the kernel refuses a journal under 1024 blocks"
    );
    assert_eq!(blocks, o.journal_blocks.map_or(blocks, u64::from));
    // The superblock's copy of the map, for e2fsck.
    assert_eq!(
        &sb.raw[0x10C..0x148],
        &ino.raw[0x28..0x64],
        "journal backup: the map"
    );
    assert_eq!(
        (le32(&sb.raw, 0x148), le32(&sb.raw, 0x14C)),
        ((ino.size() >> 32) as u32, ino.size() as u32)
    );
    let first = list[0].1;
    let js = disk.block(first);
    assert_eq!(
        (be32(&js, 0), be32(&js, 4), be32(&js, 8)),
        (0xC03B_3998, 4, 0),
        "journal superblock, version 2"
    );
    assert_eq!(
        (be32(&js, 12), u64::from(be32(&js, 16)), be32(&js, 20)),
        (4096, blocks, 1),
        "block size, length, first"
    );
    assert_eq!(
        (be32(&js, 24), be32(&js, 28), be32(&js, 32)),
        (1, 0, 0),
        "sequence 1, nothing to replay, no error"
    );
    assert_eq!(
        (be32(&js, 36), be32(&js, 40), be32(&js, 44)),
        (0, 0, 0),
        "no journal features yet"
    );
    assert_eq!(
        (&js[48..64], be32(&js, 64)),
        (&o.uuid[..], 1),
        "the file system's uuid, one user"
    );
    assert!(js[68..].iter().all(|b| *b == 0));
    for (n, (_, start, len)) in list.iter().enumerate() {
        let skip = u64::from(n == 0);
        assert!(
            disk.is_hole(start + skip, len - skip),
            "the log is not written"
        );
    }
    claim(&list, leaf, used);
    Journal {
        blocks,
        extents: list.len(),
        leaf: leaf.is_some(),
    }
}

/// Reads group 0's first inodes and everything they point to.
pub fn check(
    disk: &SparseDisk,
    sb: &Super,
    group0: &Group,
    o: &Options,
    used: &mut Vec<(u64, u64)>,
) -> Journal {
    let table = disk.block(group0.inode_table);
    // The bad-blocks inode has times and nothing else; the other reserved inodes are empty but for a checksum.
    for n in [1u32, 3, 4, 5, 6, 7, 9, 10] {
        let mut raw = inode(&table, n, sb).raw;
        raw[0x7C..0x7E].fill(0);
        if n == 1 {
            let time = (o.created as u32).to_le_bytes();
            assert_eq!(
                raw[0x08..0x14],
                [time, time, time].concat(),
                "the bad-blocks inode's times"
            );
            raw[0x08..0x14].fill(0);
        }
        assert!(raw.iter().all(|b| *b == 0), "reserved inode {n} is empty");
    }
    assert!(
        table[11 * INODE..].iter().all(|b| *b == 0),
        "inodes after 11 are free"
    );
    check_dirs(&table, sb, o, disk, used);
    check_journal(&table, sb, o, disk, used)
}
