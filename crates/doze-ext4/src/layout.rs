//! Where everything goes: each group's bitmaps and inode table, the two directories, the journal.
//!
//! The placement repeats `mke2fs`'s (e2fsprogs 1.47.0: `ext2fs_allocate_tables`, `ext2fs_mkdir`, `ext2fs_expand_dir`,
//! `ext2fs_fallocate` for the journal and the extent tree's own block), search for search, so that the image comes out
//! the same. The function names of the original are in the comments.

use crate::Error;
use crate::alloc::Used;
use crate::geometry::{BLOCKS_PER_GROUP, FLEX, Geometry};

/// The longest extent that holds data (an "initialised" one).
const MAX_EXTENT: u64 = 32768;
/// How many extents fit in an inode, and in one block of an extent tree.
pub(crate) const INODE_EXTENTS: usize = 4;
pub(crate) const BLOCK_EXTENTS: usize = 340;
/// `lost+found` is made 16 KiB long so that `e2fsck` never has to allocate to reconnect a file.
const LOST_FOUND_BLOCKS: u64 = 4;

/// Where one group's tables are. They are in the first group of its flex group, not necessarily in the group itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Tables {
    pub block_bitmap: u64,
    pub inode_bitmap: u64,
    pub inode_table: u64,
}

/// A run of a file's blocks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Extent {
    /// The first block of the file it maps.
    pub logical: u32,
    /// The block on disk it starts at.
    pub start: u64,
    pub len: u32,
}

/// A file's blocks: its extents, and the block that holds them when the inode cannot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Mapping {
    pub extents: Vec<Extent>,
    pub leaf: Option<u64>,
}

impl Mapping {
    /// Blocks of data.
    pub(crate) fn blocks(&self) -> u64 {
        self.extents.iter().map(|e| u64::from(e.len)).sum()
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Layout {
    pub geo: Geometry,
    pub tables: Vec<Tables>,
    pub root: Mapping,
    pub lost_found: Mapping,
    pub journal: Mapping,
    /// What the tables and the copies of the superblock take, before any file: the superblock's "overhead" with the
    /// journal added.
    pub overhead: u64,
    pub used: Used,
}

fn no_room() -> Error {
    Error::NoRoom
}

impl Layout {
    pub(crate) fn new(geo: Geometry) -> Result<Self, Error> {
        let mut used = Used::new(geo.blocks);
        for group in geo.super_groups() {
            used.mark(geo.group_first(group), geo.super_blocks(group));
        }
        let mut tables: Vec<Tables> = Vec::new();
        for group in 0..geo.groups {
            let placed = place_tables(&geo, group, tables.last().copied(), &mut used)?;
            tables.push(placed);
        }
        let overhead = used.count() + geo.journal_blocks;
        let root = directory(&mut used, 1)?;
        let lost_found = directory(&mut used, LOST_FOUND_BLOCKS)?;
        let journal = journal(&geo, &mut used)?;
        if used.count() >= geo.blocks {
            return Err(no_room());
        }
        Ok(Self {
            geo,
            tables,
            root,
            lost_found,
            journal,
            overhead,
            used,
        })
    }

    /// Free blocks of one group.
    pub(crate) fn free_in(&self, group: u64) -> u64 {
        free_in(&self.geo, &self.used, group)
    }

    /// Whether nothing but the group's copy of the superblock and descriptors is in use in it. Such a group's block
    /// bitmap is not written (`BLOCK_UNINIT`), except the last group's, whose bitmap may need padding.
    pub(crate) fn block_uninit(&self, group: u64) -> bool {
        let size = self.geo.group_end(group) - self.geo.group_first(group);
        group + 1 != self.geo.groups && self.free_in(group) + self.geo.super_blocks(group) == size
    }
}

fn free_in(geo: &Geometry, used: &Used, group: u64) -> u64 {
    let (first, end) = (geo.group_first(group), geo.group_end(group));
    end - first - used.used_in(first, end)
}

/// `flexbg_offset`: where a run of bitmaps or inode tables for the rest of a flex group can start.
fn flex_offset(geo: &Geometry, used: &Used, group: u64, after: u64, each: u64) -> u64 {
    let last_group = (group | (FLEX - 1)).min(geo.groups - 1);
    let size = ((last_group - group + 1) * each).min(BLOCKS_PER_GROUP / 4);
    // The place right after the previous group's table, skipping what little is in the way (a superblock copy).
    if after != 0
        && after < geo.blocks
        && let Some(found) = used.free_blocks(after, after + size, each)
    {
        return found;
    }
    let start = geo.group_first(group - group % FLEX);
    let last = geo.group_end(last_group) - 1;
    used.free_blocks(start, last, size)
        .or_else(|| used.free_blocks(start, last, each))
        .or_else(|| used.free_blocks(0, last, each))
        .unwrap_or(0)
}

/// `ext2fs_allocate_group_table` with `flex_bg`: the group's block bitmap, inode bitmap and inode table, each next
/// to the previous group's when there is one in the same flex group.
fn place_tables(
    geo: &Geometry,
    group: u64,
    previous: Option<Tables>,
    used: &mut Used,
) -> Result<Tables, Error> {
    let last_group = (group | (FLEX - 1)).min(geo.groups - 1);
    let last = geo.group_end(last_group) - 1;
    let first_in_flex = group.is_multiple_of(FLEX);
    let previous = previous.filter(|_| !first_in_flex);
    // The last flex group keeps its tables together: bitmaps for the groups it has, not for sixteen.
    let spacing = match last_group % FLEX {
        partial if first_in_flex && last_group == geo.groups - 1 && partial != 0 => partial + 1,
        _ => FLEX,
    };
    let bitmap = |used: &mut Used, after: u64| {
        let start = flex_offset(geo, used, group, after, 1);
        let found = used
            .free_blocks(start, last, 1)
            .or_else(|| used.free_blocks(geo.group_first(group), last, 1))
            .ok_or_else(no_room)?;
        used.mark(found, 1);
        Ok::<u64, Error>(found)
    };
    let block_bitmap = bitmap(used, previous.map_or(0, |p| p.block_bitmap + 1))?;
    let inode_bitmap = bitmap(
        used,
        previous.map_or(block_bitmap + spacing, |p| p.inode_bitmap + 1),
    )?;
    let each = geo.inode_table_blocks;
    let after = previous.map_or(inode_bitmap + spacing, |p| p.inode_table + each);
    let start = flex_offset(geo, used, group, after, each);
    let inode_table = used.free_blocks(start, last, each).ok_or_else(no_room)?;
    used.mark(inode_table, each);
    Ok(Tables {
        block_bitmap,
        inode_bitmap,
        inode_table,
    })
}

/// `ext2fs_mkdir` and `ext2fs_expand_dir`: a directory's blocks are the first free ones, one at a time.
fn directory(used: &mut Used, blocks: u64) -> Result<Mapping, Error> {
    let mut extents: Vec<Extent> = Vec::new();
    for logical in 0..blocks {
        let block = used.first_free(0).ok_or_else(no_room)?;
        used.mark(block, 1);
        match extents.last_mut() {
            Some(last) if last.start + u64::from(last.len) == block => last.len += 1,
            _ => extents.push(Extent {
                logical: logical as u32,
                start: block,
                len: 1,
            }),
        }
    }
    if extents.len() > INODE_EXTENTS {
        return Err(no_room());
    }
    Ok(Mapping {
        extents,
        leaf: None,
    })
}

/// `get_midpoint_journal_block`: the journal goes in the middle of the disk, where the head is closest on average.
/// Of the middle group and its neighbour (or, on small file systems, both neighbours), the one with most free.
fn journal_goal(geo: &Geometry, used: &Used) -> u64 {
    let free = |g: u64| free_in(geo, used, g);
    let mut group = (geo.blocks / 2) / BLOCKS_PER_GROUP;
    let start = if group > FLEX {
        group &= !(FLEX - 1);
        while group < geo.groups && free(group) == 0 {
            group += 1;
        }
        if group == geo.groups {
            group = 0;
        }
        group
    } else {
        group.saturating_sub(1)
    };
    let end = if group + 1 < geo.groups {
        group + 1
    } else {
        group
    };
    let mut best = start;
    for candidate in start + 1..=end {
        if free(candidate) > free(best) {
            best = candidate;
        }
    }
    geo.group_first(best)
}

/// `ext2fs_fallocate` on the empty journal inode: free runs from the goal on, each at most one extent long. When the
/// fifth extent no longer fits in the inode, the tree gets a block: the first free one from the block before the
/// journal's first (`extent_node_split`), which is claimed after the fifth run and before the sixth.
fn journal(geo: &Geometry, used: &mut Used) -> Result<Mapping, Error> {
    let mut at = journal_goal(geo, used);
    let mut extents: Vec<Extent> = Vec::new();
    let mut leaf = None;
    let mut logical = 0u64;
    while logical < geo.journal_blocks {
        let want = (geo.journal_blocks - logical).min(MAX_EXTENT);
        let (start, len) = used.free_run(at, want).ok_or_else(no_room)?;
        used.mark(start, len);
        if extents.len() == INODE_EXTENTS {
            let before_first = extents.first().map_or(0, |e| e.start.saturating_sub(1));
            let block = used.first_free(before_first).ok_or_else(no_room)?;
            used.mark(block, 1);
            leaf = Some(block);
        }
        extents.push(Extent {
            logical: logical as u32,
            start,
            len: len as u32,
        });
        logical += len;
        at = if start + len >= geo.blocks {
            0
        } else {
            start + len
        };
    }
    if extents.len() > BLOCK_EXTENTS {
        return Err(no_room());
    }
    Ok(Mapping { extents, leaf })
}
