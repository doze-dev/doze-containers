//! Builds every block of the empty file system and writes the ones that are not all zeros.

use doze_fs::fs::FsFile;

use crate::geometry::{FIRST_INO, Geometry};
use crate::inode::{self, Entry, Inode};
use crate::layout::{Layout, Mapping};
use crate::ondisk::{self, BLOCK, Desc, Super};
use crate::options::{BLOCK_SIZE, Options};
use crate::{Error, Summary};

const ROOT_INO: u32 = 2;
const JOURNAL_INO: u32 = 8;
const LOST_FOUND_INO: u32 = FIRST_INO;
/// The file type of a directory, in a directory entry.
const FT_DIR: u8 = 2;

/// A whole block to write, by its number.
type Piece = (u64, Vec<u8>);

pub(crate) fn write(
    image: &impl FsFile,
    options: &Options,
    layout: &Layout,
) -> Result<Summary, Error> {
    let geo = &layout.geo;
    let fs_seed = ondisk::fs_seed(&options.uuid);
    let mut pieces = files(options, layout, fs_seed);
    let descs = descriptors(layout, fs_seed, &mut pieces);
    pieces.retain(|(_, bytes)| bytes.iter().any(|b| *b != 0));

    let copies = geo.super_groups().count() as u64;
    let bytes_written = pieces.iter().map(|(_, b)| b.len() as u64).sum::<u64>()
        + copies * (descs.len() + ondisk::SUPER_SIZE) as u64;
    let hash_seed = options.hash_seed();
    let free_blocks = geo.blocks - layout.used.count();
    let free_inodes = geo.inodes() - u64::from(FIRST_INO);
    let sb = Super {
        inodes: geo.inodes() as u32,
        blocks: geo.blocks,
        reserved_blocks: geo.reserved_blocks,
        free_blocks,
        free_inodes: free_inodes as u32,
        inodes_per_group: geo.inodes_per_group,
        time: options.created,
        uuid: &options.uuid,
        label: &options.label,
        hash_seed: &hash_seed,
        journal_backup: journal_backup(&layout.journal, geo),
        kbytes_written: lifetime_kbytes(layout),
        overhead: layout.overhead as u32,
    };

    let image_bytes = options.size_bytes / BLOCK_SIZE * BLOCK_SIZE;
    // Emptied first: whatever the file held becomes holes, and every block this does not write must read as zeros.
    image.set_len(0)?;
    image.set_len(image_bytes)?;
    for (block, bytes) in &pieces {
        image.write_all_at(bytes, block * BLOCK_SIZE)?;
    }
    // The copies, then group 0's descriptors, and the superblock at offset 1024 last: until it is there, nothing
    // takes the image for a file system.
    for group in geo.super_groups().skip(1) {
        let at = geo.group_first(group) * BLOCK_SIZE;
        // The group number is 16 bits on disk; past that the copies all say 65535, as mke2fs's do.
        let number = u16::try_from(group).unwrap_or(u16::MAX);
        image.write_all_at(&ondisk::superblock(&sb, number), at)?;
        image.write_all_at(&descs, at + BLOCK_SIZE)?;
    }
    image.write_all_at(&descs, BLOCK_SIZE)?;
    image.write_all_at(&ondisk::superblock(&sb, 0), ondisk::SUPER_SIZE as u64)?;
    image.sync_data()?;
    Ok(Summary {
        image_bytes,
        blocks: geo.blocks,
        block_groups: geo.groups,
        inodes: geo.inodes(),
        free_blocks,
        free_inodes,
        journal_blocks: geo.journal_blocks,
        bytes_written,
        hash_seed,
    })
}

/// The superblock's "lifetime writes", in KiB, as `mke2fs` leaves it: 1, plus the blocks its block cache had let go
/// of when it looked (every block bitmap it writes, group 0's inode bitmap, the journal's extent block), plus a
/// quarter of the descriptor blocks and the superblock. Not what this crate writes ([`Summary::bytes_written`] is
/// that): the number is kept only so that the image is `mke2fs`'s to the byte. The kernel adds to it from then on.
fn lifetime_kbytes(layout: &Layout) -> u64 {
    let geo = &layout.geo;
    let bitmaps = (0..geo.groups).filter(|g| !layout.block_uninit(*g)).count() as u64;
    let let_go = bitmaps + 1 + u64::from(layout.journal.leaf.is_some());
    1 + let_go * (BLOCK_SIZE >> 10) + (geo.desc_blocks + 1) / (BLOCK_SIZE >> 10)
}

/// The first inodes, the two directories, and the journal's first block and extent block.
fn files(options: &Options, layout: &Layout, fs_seed: u32) -> Vec<Piece> {
    let time = options.created;
    let dir = |mode: u16, uid: u32, gid: u32, links: u16, map: &Mapping| Inode {
        mode: inode::S_IFDIR | mode,
        uid,
        gid,
        size: map.blocks() * BLOCK_SIZE,
        links,
        blocks: map.blocks(),
        map: inode::extent_root(map),
        time,
    };
    // The root has three links: its own two names for itself and lost+found's "..".
    let root = dir(
        options.root_mode,
        options.root_uid,
        options.root_gid,
        3,
        &layout.root,
    );
    let lost_found = dir(0o700, 0, 0, 2, &layout.lost_found);
    let journal = Inode {
        mode: inode::S_IFREG | 0o600,
        uid: 0,
        gid: 0,
        size: layout.geo.journal_blocks * BLOCK_SIZE,
        links: 1,
        blocks: layout.journal.blocks() + u64::from(layout.journal.leaf.is_some()),
        map: inode::extent_root(&layout.journal),
        time,
    };
    let mut table = vec![0u8; BLOCK];
    for ino in 1..=FIRST_INO {
        let bytes = match ino {
            1 => inode::reserved_inode(ino, Some(time), fs_seed),
            ROOT_INO => inode::inode(&root, ino, fs_seed),
            JOURNAL_INO => inode::inode(&journal, ino, fs_seed),
            LOST_FOUND_INO => inode::inode(&lost_found, ino, fs_seed),
            _ => inode::reserved_inode(ino, None, fs_seed),
        };
        ondisk::put(&mut table, (ino as usize - 1) * ondisk::INODE_SIZE, &bytes);
    }
    let mut pieces = Vec::new();
    if let Some(first) = layout.tables.first() {
        pieces.push((first.inode_table, table));
    }
    directories(layout, fs_seed, &mut pieces);
    if let Some(first) = layout.journal.extents.first() {
        let blocks = layout.geo.journal_blocks as u32;
        pieces.push((first.start, inode::journal_super(blocks, &options.uuid)));
    }
    if let Some(leaf) = layout.journal.leaf {
        pieces.push((
            leaf,
            inode::extent_leaf(&layout.journal, JOURNAL_INO, fs_seed),
        ));
    }
    pieces
}

/// The root's one block, and lost+found's: its first with "." and "..", the rest empty.
fn directories(layout: &Layout, fs_seed: u32, pieces: &mut Vec<Piece>) {
    let entry = |ino, name| Entry {
        ino,
        name,
        kind: FT_DIR,
    };
    let root = [
        entry(ROOT_INO, &b"."[..]),
        entry(ROOT_INO, b".."),
        entry(LOST_FOUND_INO, b"lost+found"),
    ];
    if let Some(block) = blocks_of(&layout.root).next() {
        pieces.push((block, inode::dir_block(&root, ROOT_INO, fs_seed)));
    }
    let first = [entry(LOST_FOUND_INO, &b"."[..]), entry(ROOT_INO, b"..")];
    for (n, block) in blocks_of(&layout.lost_found).enumerate() {
        let entries: &[Entry<'_>] = if n == 0 { &first } else { &[] };
        pieces.push((block, inode::dir_block(entries, LOST_FOUND_INO, fs_seed)));
    }
}

fn blocks_of(map: &Mapping) -> impl Iterator<Item = u64> + '_ {
    map.extents
        .iter()
        .flat_map(|e| e.start..e.start + u64::from(e.len))
}

/// What the superblock keeps of the journal's inode, for `e2fsck` to find the journal when the inode is damaged.
fn journal_backup(journal: &Mapping, geo: &Geometry) -> [u8; 68] {
    let size = geo.journal_blocks * BLOCK_SIZE;
    let mut b = [0u8; 68];
    ondisk::put(&mut b, 0, &inode::extent_root(journal));
    ondisk::put(&mut b, 60, &((size >> 32) as u32).to_le_bytes());
    ondisk::put(&mut b, 64, &(size as u32).to_le_bytes());
    b
}

/// The group descriptors, padded to whole blocks. Adds to `pieces` the bitmaps that have to be on disk: the block
/// bitmap of every group that has anything in it besides a superblock copy, and group 0's inode bitmap.
fn descriptors(layout: &Layout, fs_seed: u32, pieces: &mut Vec<Piece>) -> Vec<u8> {
    let geo = &layout.geo;
    let mut out = vec![0u8; geo.desc_blocks as usize * BLOCK];
    for (group, tables) in (0u64..).zip(&layout.tables) {
        let first = group == 0;
        let reserved = if first { FIRST_INO } else { 0 };
        let mut desc = Desc {
            block_bitmap: tables.block_bitmap,
            inode_bitmap: tables.inode_bitmap,
            inode_table: tables.inode_table,
            free_blocks: layout.free_in(group) as u32,
            free_inodes: geo.inodes_per_group - reserved,
            used_dirs: if first { 2 } else { 0 },
            // The image is sparse: an inode table nobody wrote reads as zeros, which is what "zeroed" promises.
            flags: ondisk::BG_INODE_ZEROED,
            itable_unused: geo.inodes_per_group - reserved,
            ..Desc::default()
        };
        if layout.block_uninit(group) {
            desc.flags |= ondisk::BG_BLOCK_UNINIT;
        } else {
            let bitmap = block_bitmap(layout, group);
            desc.block_bitmap_csum = ondisk::bitmap_csum(fs_seed, &bitmap, BLOCK as u32 * 8);
            pieces.push((tables.block_bitmap, bitmap));
        }
        if first {
            let bitmap = inode_bitmap(geo, u64::from(FIRST_INO));
            desc.inode_bitmap_csum = ondisk::bitmap_csum(fs_seed, &bitmap, geo.inodes_per_group);
            pieces.push((tables.inode_bitmap, bitmap));
        } else {
            desc.flags |= ondisk::BG_INODE_UNINIT;
        }
        let bytes = ondisk::group_desc(&desc, group as u32, fs_seed);
        ondisk::put(&mut out, group as usize * ondisk::DESC_SIZE, &bytes);
    }
    out
}

/// One group's block bitmap: a bit per block in use, and every bit past the end of a short last group.
fn block_bitmap(layout: &Layout, group: u64) -> Vec<u8> {
    let geo = &layout.geo;
    let (first, end) = (geo.group_first(group), geo.group_end(group));
    let mut bitmap = vec![0u8; BLOCK];
    for (from, to) in layout.used.pieces(first, end) {
        ondisk::set_bits(&mut bitmap, from - first, to - first);
    }
    ondisk::set_bits(&mut bitmap, end - first, BLOCK_SIZE * 8);
    bitmap
}

/// Group 0's inode bitmap: the first `used` inodes, and every bit past the group's last inode.
fn inode_bitmap(geo: &Geometry, used: u64) -> Vec<u8> {
    let mut bitmap = vec![0u8; BLOCK];
    ondisk::set_bits(&mut bitmap, 0, used);
    ondisk::set_bits(&mut bitmap, u64::from(geo.inodes_per_group), BLOCK_SIZE * 8);
    bitmap
}
